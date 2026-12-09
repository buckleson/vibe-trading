import os

from flask import jsonify, make_response, request
from flask_restx import Namespace, Resource
from marshmallow import ValidationError

from database.auth_db import verify_api_key
from database.settings_db import get_analyze_mode
from limiter import limiter
from utils.broker_keys import live_broker
from utils.logging import get_logger

from .account_schema import PingSchema

API_RATE_LIMIT = os.getenv("API_RATE_LIMIT", "10 per second")
api = Namespace("brokerstatus", description="Broker login status and trading mode")

logger = get_logger(__name__)
schema = PingSchema()


@api.route("/", strict_slashes=False)
class BrokerStatus(Resource):
    @limiter.limit(API_RATE_LIMIT)
    def post(self):
        """Whether a broker session is live today, which broker, and Live or Sandbox mode.

        Returns no token and no key.
        """
        try:
            data = schema.load(request.get_json(silent=True))
            if not verify_api_key(data["apikey"]):
                return make_response(
                    jsonify({"status": "error", "message": "Invalid HyperTrade API key"}), 403
                )
            broker = live_broker()
            return make_response(
                jsonify(
                    {
                        "status": "success",
                        "data": {
                            "broker": broker,
                            "logged_in": broker is not None,
                            "mode": "analyze" if get_analyze_mode() else "live",
                        },
                    }
                ),
                200,
            )
        except ValidationError as err:
            return make_response(jsonify({"status": "error", "message": err.messages}), 400)
        except Exception:
            logger.exception("Unexpected error in broker status endpoint")
            return make_response(
                jsonify({"status": "error", "message": "An unexpected error occurred"}), 500
            )
